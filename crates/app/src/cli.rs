use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use omarchy_drive_core::config::{Config, Dirs, PairMode, ProviderKind, SyncPair, expand_tilde};
use omarchy_drive_core::engine::PairEngine;
use omarchy_drive_core::state::State;
use omarchy_drive_core::status::{PairState, StatusDoc, StatusHub};

use crate::ipc::{self, Request};
use omarchy_drive_core::token_store;

use crate::auth_flow::{self, Target};
use crate::{daemon, providers};

#[derive(Parser)]
#[command(
    name = "omarchy-drive",
    version,
    about = "Sincronização bidirecional de Google Drive e OneDrive para o Omarchy"
)]
pub struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

impl Cli {
    pub fn is_daemon(&self) -> bool {
        matches!(self.cmd, Cmd::Daemon)
    }
}

#[derive(Subcommand)]
enum Cmd {
    /// Configura as credenciais OAuth do app (uma vez por provedor).
    #[command(subcommand)]
    Setup(SetupCmd),
    /// Gerencia contas (Google/Microsoft).
    #[command(subcommand)]
    Account(AccountCmd),
    /// Gerencia pares de sincronização (pasta local ↔ pasta remota).
    #[command(subcommand)]
    Pair(PairCmd),
    /// Mostra o status (lido do daemon).
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Sincroniza agora. Sem daemon rodando, executa um ciclo neste processo.
    Sync {
        pair: Option<String>,
        /// Libera exclusões em massa retidas pela proteção.
        #[arg(long)]
        confirm_deletes: bool,
    },
    /// Libera uma exclusão em massa retida (`--undo` desiste dela: os itens
    /// voltam a aparecer na pasta sob demanda).
    Confirm {
        pair: String,
        #[arg(long)]
        undo: bool,
    },
    /// Mantém offline um arquivo ou pasta de um par sob demanda (baixa e não
    /// deixa sair do cache).
    Pin { path: PathBuf },
    /// Desfaz o `pin`: o conteúdo volta a poder sair do cache.
    Unpin { path: PathBuf },
    /// Uso do cache dos pares sob demanda (`--clear` libera o que pode ser
    /// baixado de novo; edições pendentes e fixados ficam).
    Cache {
        pair: Option<String>,
        #[arg(long)]
        clear: bool,
    },
    /// Pausa um par (ou todos). Persiste entre reinícios.
    Pause { pair: Option<String> },
    /// Retoma um par (ou todos).
    Resume { pair: Option<String> },
    /// Lista os conflitos registrados (`--clear` limpa a lista).
    Conflicts {
        #[arg(long)]
        clear: bool,
    },
    /// Abre a pasta local do par no gerenciador de arquivos.
    Open { pair: Option<String> },
    /// Abre no navegador o documento de um atalho `.gdoc`/`.gsheet`/...
    /// (usado pelo gerenciador de arquivos).
    OpenUrl { file: PathBuf },
    /// Roda o daemon em primeiro plano (use o serviço systemd).
    Daemon,
}

#[derive(Subcommand)]
enum SetupCmd {
    /// Client OAuth do tipo "Desktop app" criado no Google Cloud Console.
    Google {
        #[arg(long)]
        client_id: String,
        #[arg(long)]
        client_secret: String,
    },
    /// App registrado no Microsoft Entra (public client, redirect http://localhost).
    Microsoft {
        #[arg(long)]
        client_id: String,
    },
}

#[derive(Subcommand)]
enum AccountCmd {
    /// Conecta uma conta pelo navegador; o nome vem do e-mail. Se a conta já
    /// existir, só renova o login.
    Connect {
        #[arg(long, value_enum)]
        provider: ProviderArg,
    },
    /// Cancela uma autorização em andamento.
    Cancel,
    /// Autoriza uma conta pelo navegador, com nome escolhido.
    Add {
        name: String,
        #[arg(long, value_enum)]
        provider: ProviderArg,
    },
    /// Autoriza de novo uma conta existente (token vencido ou revogado), sem mexer nos pares.
    Reauth {
        name: String,
        /// Aceita uma conta do provedor diferente da autorizada antes.
        #[arg(long)]
        force: bool,
    },
    List,
    /// Remove a conta e seus tokens. Sem `--with-pairs`, recusa se a conta
    /// ainda tiver pares; com a flag, remove os pares junto (as pastas e os
    /// arquivos locais e remotos são mantidos).
    Remove {
        name: String,
        #[arg(long)]
        with_pairs: bool,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum ProviderArg {
    Gdrive,
    Onedrive,
}

impl From<ProviderArg> for ProviderKind {
    fn from(p: ProviderArg) -> Self {
        match p {
            ProviderArg::Gdrive => ProviderKind::Gdrive,
            ProviderArg::Onedrive => ProviderKind::Onedrive,
        }
    }
}

#[derive(Subcommand)]
enum PairCmd {
    Add {
        name: String,
        #[arg(long)]
        account: String,
        /// Pasta local (ex.: ~/GoogleDrive).
        #[arg(long)]
        local: PathBuf,
        /// Pasta no drive ("" = raiz).
        #[arg(long, default_value = "")]
        remote: String,
        /// Sync seletivo: só estes subcaminhos (repetível).
        #[arg(long)]
        include: Vec<String>,
        /// Padrões glob extras a ignorar (repetível).
        #[arg(long)]
        ignore: Vec<String>,
        /// Só baixa; nunca altera o remoto.
        #[arg(long)]
        download_only: bool,
        /// Sempre varre a pasta inteira (use em pastas de rede/montadas).
        #[arg(long)]
        full_scan_only: bool,
        /// Arquivos sob demanda: monta a pasta (vazia) e baixa ao abrir.
        #[arg(long, conflicts_with = "full_scan_only")]
        on_demand: bool,
    },
    List,
    /// Remove o par (os arquivos locais e remotos são mantidos).
    Remove {
        name: String,
        /// Remove mesmo com envios pendentes (par sob demanda); as edições não
        /// enviadas ficam na pasta de cache para recuperação manual.
        #[arg(long)]
        force: bool,
    },
}

fn load() -> Result<(Dirs, Config)> {
    let dirs = Dirs::get()?;
    let cfg = Config::load(&dirs.config_file())?;
    Ok((dirs, cfg))
}

/// Apaga o estado SQLite de um par removido.
fn remove_pair_db(dirs: &Dirs, pair: &str) {
    let db = dirs.pair_db(pair);
    for ext in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{ext}", db.display()));
    }
}

/// Avisa o daemon (se estiver rodando) que a configuração mudou.
async fn notify_reload(dirs: &Dirs) {
    if dirs.socket().exists() {
        let _ = ipc::call(&dirs.socket(), &Request::Reload).await;
    }
}

async fn daemon_call(dirs: &Dirs, req: Request) -> Result<()> {
    let r = ipc::call(&dirs.socket(), &req).await?;
    if r.ok {
        println!("{}", r.message);
        Ok(())
    } else {
        bail!(r.message)
    }
}

pub async fn run(cli: Cli) -> Result<()> {
    match cli.cmd {
        Cmd::Setup(s) => {
            let (dirs, mut cfg) = load()?;
            match s {
                SetupCmd::Google {
                    client_id,
                    client_secret,
                } => {
                    cfg.oauth.google_client_id = Some(client_id);
                    cfg.oauth.google_client_secret = Some(client_secret);
                }
                SetupCmd::Microsoft { client_id } => {
                    cfg.oauth.microsoft_client_id = Some(client_id)
                }
            }
            cfg.save(&dirs.config_file())?;
            println!("Credenciais salvas em {}", dirs.config_file().display());
        }

        Cmd::Account(AccountCmd::Connect { provider }) => {
            println!(
                "{}",
                auth_flow::run(provider.into(), Target::Connect).await?
            );
        }
        Cmd::Account(AccountCmd::Cancel) => {
            if auth_flow::cancel()? {
                println!("Autorização cancelada.");
            } else {
                println!("Nenhuma autorização em andamento.");
            }
        }
        Cmd::Account(AccountCmd::Add { name, provider }) => {
            println!(
                "{}",
                auth_flow::run(provider.into(), Target::Add(name)).await?
            );
        }
        Cmd::Account(AccountCmd::Reauth { name, force }) => {
            let (_, cfg) = load()?;
            let kind = cfg
                .account(&name)
                .with_context(|| format!("conta {name} não encontrada"))?
                .provider;
            println!(
                "{}",
                auth_flow::run(kind, Target::Reauth { name, force }).await?
            );
        }
        Cmd::Account(AccountCmd::List) => {
            let (_, cfg) = load()?;
            if cfg.accounts.is_empty() {
                println!(
                    "Nenhuma conta. Use `omarchy-drive account connect --provider gdrive|onedrive` ou o painel da barra."
                );
            }
            for a in &cfg.accounts {
                println!("{:<16} {:<9} {}", a.name, a.provider.to_string(), a.label);
            }
        }
        Cmd::Account(AccountCmd::Remove { name, with_pairs }) => {
            let (dirs, mut cfg) = load()?;
            anyhow::ensure!(cfg.account(&name).is_some(), "conta {name} não encontrada");
            let pairs: Vec<String> = cfg
                .pairs
                .iter()
                .filter(|p| p.account == name)
                .map(|p| p.name.clone())
                .collect();
            if !pairs.is_empty() && !with_pairs {
                bail!(
                    "a conta ainda é usada por: {}. Remova os pares antes ou use --with-pairs",
                    pairs.join(", ")
                );
            }
            for p in cfg.pairs.iter().filter(|p| p.account == name) {
                let n = ondemand_pending(&dirs, p);
                if n > 0 {
                    bail!(
                        "o par {} tem {n} alteração(ões) ainda não enviada(s); espere o envio ou \
                         remova-o antes com `pair remove {} --force`",
                        p.name,
                        p.name
                    );
                }
            }
            cfg.pairs.retain(|p| p.account != name);
            cfg.accounts.retain(|a| a.name != name);
            cfg.save(&dirs.config_file())?;
            for p in &pairs {
                remove_pair_db(&dirs, p);
            }
            let store = token_store::detect(&dirs.tokens_dir()).await;
            if let Err(e) = store.delete(&name).await {
                eprintln!(
                    "aviso: não foi possível apagar os tokens de {name} ({}): {e:#}",
                    store.kind()
                );
            }
            notify_reload(&dirs).await;
            if pairs.is_empty() {
                println!("Conta {name} removida.");
            } else {
                println!(
                    "Conta {name} removida com os pares {} (arquivos mantidos nos dois lados).",
                    pairs.join(", ")
                );
            }
        }

        Cmd::Pair(PairCmd::Add {
            name,
            account,
            local,
            remote,
            include,
            ignore,
            download_only,
            full_scan_only,
            on_demand,
        }) => {
            let (dirs, mut cfg) = load()?;
            if cfg.pair(&name).is_some() {
                bail!("já existe um par chamado {name}");
            }
            let acc = cfg
                .account(&account)
                .with_context(|| format!("conta {account} não existe"))?
                .clone();
            let local = std::path::absolute(expand_tilde(&local))?;
            if let Some(other) = cfg
                .pairs
                .iter()
                .find(|p| p.local.starts_with(&local) || local.starts_with(&p.local))
            {
                bail!(
                    "a pasta se sobrepõe ao par {} ({})",
                    other.name,
                    other.local.display()
                );
            }
            if on_demand {
                prepare_on_demand_dir(&local)?;
            } else {
                std::fs::create_dir_all(&local)?;
            }
            let remote = remote.trim_matches('/').to_string();
            // Valida (e cria, se preciso) a pasta remota agora, para errar cedo.
            let provider =
                providers::build(&cfg, &token_store::detect(&dirs.tokens_dir()).await, &acc)?;
            let root = provider.resolve_folder(&remote).await?;
            println!(
                "Pasta remota \"{}\" ok (id {}).",
                if remote.is_empty() { "/" } else { &remote },
                root.id
            );
            cfg.pairs.push(SyncPair {
                name: name.clone(),
                account,
                local: local.clone(),
                remote,
                include,
                ignore,
                download_only,
                full_scan_only,
                paused: false,
                mode: if on_demand {
                    PairMode::OnDemand
                } else {
                    PairMode::Mirror
                },
                cache_max_bytes: None,
            });
            cfg.save(&dirs.config_file())?;
            println!("Par {name} criado: {}", local.display());
            notify_reload(&dirs).await;
        }
        Cmd::Pair(PairCmd::List) => {
            let (_, cfg) = load()?;
            if cfg.pairs.is_empty() {
                println!("Nenhum par. Use `omarchy-drive pair add`.");
            }
            for p in &cfg.pairs {
                let flags = [
                    p.paused.then_some("pausado"),
                    p.download_only.then_some("só download"),
                    p.full_scan_only.then_some("varredura completa"),
                    (!p.include.is_empty()).then_some("seletivo"),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(", ");
                println!(
                    "{:<14} {:<12} {} ↔ /{} {}",
                    p.name,
                    p.account,
                    p.local.display(),
                    p.remote,
                    if flags.is_empty() {
                        String::new()
                    } else {
                        format!("[{flags}]")
                    }
                );
            }
        }
        Cmd::Pair(PairCmd::Remove { name, force }) => {
            let (dirs, mut cfg) = load()?;
            let pair = cfg
                .pair(&name)
                .with_context(|| format!("par {name} não encontrado"))?
                .clone();
            let pending = ondemand_pending(&dirs, &pair);
            if pending > 0 && !force {
                bail!(
                    "o par {name} tem {pending} alteração(ões) ainda não enviada(s); espere o envio \
                     ou use --force (as edições ficam em {})",
                    dirs.state.join("cache").join(&name).display()
                );
            }
            cfg.pairs.retain(|p| p.name != name);
            cfg.save(&dirs.config_file())?;
            // O daemon desmonta a pasta antes de o estado sumir.
            notify_reload(&dirs).await;
            remove_pair_db(&dirs, &name);
            let cache = dirs.state.join("cache").join(&name);
            if pending == 0 {
                let _ = std::fs::remove_dir_all(&cache);
            } else {
                println!("Edições não enviadas mantidas em {}", cache.display());
            }
            println!("Par {name} removido (arquivos mantidos nos dois lados).");
        }

        Cmd::Status { json } => {
            let dirs = Dirs::get()?;
            let doc: Option<StatusDoc> = std::fs::read(dirs.status_file())
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok());
            match (json, doc) {
                (true, Some(d)) => println!("{}", serde_json::to_string_pretty(&d)?),
                (true, None) => println!("{{\"running\": false}}"),
                (false, None) => println!(
                    "Daemon parado. Inicie com `systemctl --user enable --now omarchy-drive`."
                ),
                (false, Some(d)) => print_status(&d),
            }
        }

        Cmd::Sync {
            pair,
            confirm_deletes,
        } => {
            let (dirs, cfg) = load()?;
            if dirs.socket().exists() && ipc::call(&dirs.socket(), &Request::Reload).await.is_ok() {
                if confirm_deletes {
                    let p = pair.context("informe o par para confirmar exclusões")?;
                    return daemon_call(&dirs, Request::ConfirmDeletes { pair: p }).await;
                }
                return daemon_call(&dirs, Request::SyncNow { pair }).await;
            }
            // Sem daemon: um ciclo aqui mesmo.
            let status = Arc::new(StatusHub::new(None));
            let mut ran = 0;
            for p in cfg
                .pairs
                .iter()
                .filter(|p| pair.as_deref().is_none_or(|x| x == p.name))
            {
                let acc = cfg
                    .account(&p.account)
                    .with_context(|| format!("conta {} não existe", p.account))?;
                let provider =
                    providers::build(&cfg, &token_store::detect(&dirs.tokens_dir()).await, acc)?;
                let engine = PairEngine::new(
                    p.clone(),
                    provider,
                    State::open(&dirs.pair_db(&p.name))?,
                    cfg.settings.clone(),
                    status.clone(),
                )?;
                loop {
                    let r = engine.sync_once(confirm_deletes).await?;
                    println!(
                        "{}: {} ações, {} falhas{}",
                        p.name,
                        r.executed,
                        r.failed,
                        if r.held_deletes > 0 {
                            format!(
                                ", {} exclusões retidas (use --confirm-deletes)",
                                r.held_deletes
                            )
                        } else {
                            String::new()
                        }
                    );
                    if !r.rerun {
                        break;
                    }
                }
                ran += 1;
            }
            if ran == 0 {
                bail!("nenhum par encontrado");
            }
        }
        Cmd::Confirm { pair, undo } => {
            let dirs = Dirs::get()?;
            let req = if undo {
                Request::UndoDeletes { pair }
            } else {
                Request::ConfirmDeletes { pair }
            };
            daemon_call(&dirs, req).await?;
        }
        Cmd::Pin { path } => pin(&path, true).await?,
        Cmd::Unpin { path } => pin(&path, false).await?,
        Cmd::Cache { pair, clear } => {
            let (dirs, cfg) = load()?;
            let pairs: Vec<&SyncPair> = cfg
                .pairs
                .iter()
                .filter(|p| p.mode == PairMode::OnDemand)
                .filter(|p| pair.as_deref().is_none_or(|x| x == p.name))
                .collect();
            if pairs.is_empty() {
                bail!("nenhum par sob demanda correspondente");
            }
            for p in pairs {
                let st = State::open(&dirs.pair_db(&p.name))?;
                let dir = dirs.state.join("cache").join(&p.name);
                if clear {
                    let view = omarchy_drive_core::ondemand::pair::build_view(&st)?;
                    let prot = omarchy_drive_core::ondemand::cache::pinned_files(&st, &view)?;
                    let (n, bytes) =
                        omarchy_drive_core::ondemand::cache::clear_clean(&st, &dir, &prot)?;
                    println!("{}: {n} arquivo(s) liberado(s), {}", p.name, human(bytes));
                }
                let used = st.cache_used().unwrap_or(0);
                let pinned = st.pinned().map(|v| v.len()).unwrap_or(0);
                let pending = ondemand_pending(&dirs, p);
                println!(
                    "{}: {} de {} em cache, {pinned} fixado(s), {pending} envio(s) pendente(s)",
                    p.name,
                    human(used),
                    human(p.cache_limit(&cfg.settings))
                );
            }
        }
        Cmd::Pause { pair } => daemon_call(&Dirs::get()?, Request::Pause { pair }).await?,
        Cmd::Resume { pair } => daemon_call(&Dirs::get()?, Request::Resume { pair }).await?,
        Cmd::Conflicts { clear } => {
            let dirs = Dirs::get()?;
            if clear {
                return daemon_call(&dirs, Request::ClearConflicts { pair: None }).await;
            }
            let doc: StatusDoc = serde_json::from_slice(
                &std::fs::read(dirs.status_file()).context("daemon parado")?,
            )?;
            let mut any = false;
            for (name, p) in &doc.pairs {
                for c in &p.conflicts {
                    any = true;
                    println!("{name}: {}/{c}", p.local);
                }
            }
            if !any {
                println!("Nenhum conflito.");
            }
        }
        Cmd::Open { pair } => {
            let (_, cfg) = load()?;
            let p = match pair {
                Some(n) => cfg
                    .pair(&n)
                    .with_context(|| format!("par {n} não encontrado"))?,
                None => cfg.pairs.first().context("nenhum par configurado")?,
            };
            std::process::Command::new("xdg-open")
                .arg(&p.local)
                .spawn()?;
        }
        Cmd::OpenUrl { file } => {
            let bytes =
                std::fs::read(&file).with_context(|| format!("lendo {}", file.display()))?;
            anyhow::ensure!(
                bytes.len() <= 64 * 1024,
                "{} não é um atalho do omarchy-drive",
                file.display()
            );
            let url = omarchy_drive_core::shortcut::url_from(&bytes).with_context(|| {
                format!(
                    "{} não é um atalho válido de documento do Google",
                    file.display()
                )
            })?;
            std::process::Command::new("xdg-open")
                .arg(&url)
                .spawn()
                .context("abrindo o navegador")?;
        }
        Cmd::Daemon => daemon::run(Dirs::get()?).await?,
    }
    Ok(())
}

fn human(bytes: u64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1024.0 && i < units.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    format!("{v:.1} {}", units[i])
}

fn print_status(d: &StatusDoc) {
    for n in &d.notices {
        println!("aviso: {n}");
    }
    if d.pairs.is_empty() {
        println!("Daemon rodando, nenhum par configurado.");
    }
    for (name, p) in &d.pairs {
        let state = match p.state {
            PairState::Idle => "em dia",
            PairState::Syncing => "sincronizando",
            PairState::Paused => "pausado",
            PairState::Offline => "offline",
            PairState::Error => "erro",
            PairState::NeedsConfirm => "aguardando confirmação",
            PairState::AuthExpired => "login expirado",
        };
        println!("● {name} [{}] — {state}", p.provider);
        println!("  {} ↔ /{}", p.local, p.remote);
        if let Some(n) = p.listing {
            println!("  listando o drive: {n} itens recebidos (primeira listagem)");
        }
        if p.mode.as_deref() == Some("on-demand") {
            println!(
                "  sob demanda: {} de {} em cache, {} envio(s) pendente(s)",
                human(p.cache_used.unwrap_or(0)),
                human(p.cache_limit.unwrap_or(0)),
                p.pending_uploads.unwrap_or(0)
            );
        }
        if let Some(t) = p.last_sync {
            println!(
                "  última sincronização: {}",
                t.with_timezone(&chrono::Local).format("%d/%m %H:%M:%S")
            );
        }
        if p.queued > 0 {
            println!(
                "  na fila: {}  transferindo: {}",
                p.queued,
                p.active.join(", ")
            );
        }
        if let (Some(u), Some(t)) = (p.quota_used, p.quota_total) {
            println!("  armazenamento: {} de {}", human(u), human(t));
        }
        if p.pending_deletes > 0 {
            println!(
                "  ⚠ {} exclusões retidas: `omarchy-drive confirm {name}`",
                p.pending_deletes
            );
        }
        if !p.conflicts.is_empty() {
            println!(
                "  ⚠ {} conflito(s): `omarchy-drive conflicts`",
                p.conflicts.len()
            );
        }
        if let Some(e) = &p.last_error {
            println!("  último erro: {e}");
        }
        for w in &p.warnings {
            println!("  aviso: {w}");
        }
    }
}

/// A pasta de um par sob demanda vira ponto de montagem: precisa estar vazia
/// (o conteúdo ficaria escondido sob a montagem). Cria a pasta se não existir.
fn prepare_on_demand_dir(local: &std::path::Path) -> Result<()> {
    match std::fs::read_dir(local) {
        Ok(mut it) => {
            if it.next().is_some() {
                bail!(
                    "a pasta {} não está vazia; um par sob demanda precisa de uma pasta vazia \
                     (o conteúdo ficaria escondido sob a montagem)",
                    local.display()
                );
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir_all(local)?;
            Ok(())
        }
        Err(e) => Err(e).with_context(|| format!("lendo {}", local.display())),
    }
}

/// Alterações de um par sob demanda ainda não enviadas (0 no espelho ou sem
/// estado).
fn ondemand_pending(dirs: &Dirs, pair: &SyncPair) -> usize {
    if pair.mode != PairMode::OnDemand || !dirs.pair_db(&pair.name).exists() {
        return 0;
    }
    State::open(&dirs.pair_db(&pair.name))
        .and_then(|st| omarchy_drive_core::ondemand::journal::load(&st))
        .map(|ops| ops.len())
        .unwrap_or(0)
}

/// `pin`/`unpin`: acha o par sob demanda que contém o caminho e marca o item.
async fn pin(path: &std::path::Path, pinned: bool) -> Result<()> {
    let (dirs, cfg) = load()?;
    let abs = std::path::absolute(expand_tilde(path))?;
    let pair = cfg
        .pairs
        .iter()
        .filter(|p| p.mode == PairMode::OnDemand)
        .find(|p| abs.starts_with(&p.local))
        .with_context(|| format!("{} não está num par sob demanda", abs.display()))?;
    let rel = abs
        .strip_prefix(&pair.local)?
        .to_string_lossy()
        .trim_matches('/')
        .to_string();
    let st = State::open(&dirs.pair_db(&pair.name))?;
    let view = omarchy_drive_core::ondemand::pair::build_view(&st)?;
    let ino = view
        .resolve(&rel)
        .with_context(|| format!("{rel} não existe no par {}", pair.name))?;
    st.set_pinned(ino, pinned)?;
    drop(st);
    if pinned {
        println!("{} será mantido offline.", abs.display());
        if dirs.socket().exists() {
            let _ = ipc::call(
                &dirs.socket(),
                &Request::SyncNow {
                    pair: Some(pair.name.clone()),
                },
            )
            .await;
        }
    } else {
        println!("{} pode sair do cache de novo.", abs.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pasta_sob_demanda_vazia_ou_ausente_e_aceita() {
        let d = tempfile::tempdir().unwrap();
        prepare_on_demand_dir(d.path()).unwrap();
        let nova = d.path().join("a/b");
        prepare_on_demand_dir(&nova).unwrap();
        assert!(nova.is_dir());
    }

    #[test]
    fn pasta_sob_demanda_com_conteudo_e_recusada() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("x.txt"), b"x").unwrap();
        let e = prepare_on_demand_dir(d.path()).unwrap_err();
        assert!(e.to_string().contains("não está vazia"), "{e}");
    }
}
