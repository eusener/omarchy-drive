//! Configuração em `~/.config/omarchy-drive/config.toml`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind {
    Gdrive,
    Onedrive,
}

impl std::fmt::Display for ProviderKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ProviderKind::Gdrive => "gdrive",
            ProviderKind::Onedrive => "onedrive",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Account {
    /// Nome curto escolhido pelo usuário (ex.: `pessoal`, `trabalho`).
    pub name: String,
    pub provider: ProviderKind,
    /// E-mail/identificação mostrada no status.
    #[serde(default)]
    pub label: String,
    /// Client OAuth que autorizou a conta. Contas antigas não têm o campo e
    /// usam o client de `[oauth]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
}

/// Como o par apresenta o drive na pasta local.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PairMode {
    /// Cópia completa no disco, sincronizada nos dois sentidos.
    #[default]
    Mirror,
    /// Montagem FUSE: a árvore inteira aparece e o conteúdo é baixado ao abrir.
    OnDemand,
}

impl PairMode {
    fn is_mirror(&self) -> bool {
        *self == PairMode::Mirror
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncPair {
    pub name: String,
    pub account: String,
    /// Pasta local espelhada.
    pub local: PathBuf,
    /// Caminho da pasta no drive (`""` = raiz).
    #[serde(default)]
    pub remote: String,
    /// Sync seletivo: se não vazio, só estes subcaminhos são sincronizados.
    #[serde(default)]
    pub include: Vec<String>,
    /// Padrões glob extras a ignorar (além dos padrões embutidos).
    #[serde(default)]
    pub ignore: Vec<String>,
    /// Só baixa (nunca envia nem apaga no remoto).
    #[serde(default)]
    pub download_only: bool,
    #[serde(default)]
    pub paused: bool,
    /// Sempre varre a pasta inteira (pastas de rede, onde o inotify não vê
    /// mudanças feitas por outras máquinas).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub full_scan_only: bool,
    /// Espelho (padrão) ou sob demanda. Configs antigas não têm o campo.
    #[serde(default, skip_serializing_if = "PairMode::is_mirror")]
    pub mode: PairMode,
    /// Limite do cache de conteúdo deste par (só sob demanda); sem valor,
    /// vale `settings.cache_max_bytes`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_max_bytes: Option<u64>,
}

impl SyncPair {
    /// Limite efetivo do cache de conteúdo do par.
    pub fn cache_limit(&self, settings: &Settings) -> u64 {
        self.cache_max_bytes.unwrap_or(settings.cache_max_bytes)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Intervalo de consulta de mudanças remotas, em segundos.
    pub poll_interval_secs: u64,
    /// Teto do intervalo de consulta: a cada ciclo ocioso seguido o intervalo
    /// dobra até este valor (mudanças locais continuam imediatas via inotify).
    /// Igual ou menor que `poll_interval_secs` desliga o recuo.
    pub poll_interval_max_secs: u64,
    /// Proteção contra exclusão em massa: acima disso, o par é pausado e
    /// pede confirmação.
    pub max_deletes_without_confirm: usize,
    /// Transferências simultâneas.
    pub parallel_transfers: usize,
    pub notifications: bool,
    /// Limite padrão do cache de conteúdo dos pares sob demanda, em bytes.
    pub cache_max_bytes: u64,
    /// Processos extras (além da lista embutida) que não podem disparar
    /// downloads na montagem sob demanda (miniaturas, indexadores).
    pub ondemand_background_readers: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            poll_interval_secs: 30,
            poll_interval_max_secs: 300,
            max_deletes_without_confirm: 50,
            parallel_transfers: 4,
            notifications: true,
            cache_max_bytes: 10 * 1024 * 1024 * 1024,
            ondemand_background_readers: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OAuthClients {
    /// Client OAuth "Desktop app" do Google Cloud.
    pub google_client_id: Option<String>,
    pub google_client_secret: Option<String>,
    /// App "public client" registrado no Microsoft Entra.
    pub microsoft_client_id: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub settings: Settings,
    #[serde(default)]
    pub oauth: OAuthClients,
    #[serde(default, rename = "account")]
    pub accounts: Vec<Account>,
    #[serde(default, rename = "pair")]
    pub pairs: Vec<SyncPair>,
}

#[derive(Debug, Clone)]
pub struct Dirs {
    pub config: PathBuf,
    pub state: PathBuf,
    pub runtime: PathBuf,
}

impl Dirs {
    pub fn get() -> Result<Self> {
        let base = directories::BaseDirs::new().context("diretório home não encontrado")?;
        let config = base.config_dir().join("omarchy-drive");
        let state = base
            .state_dir()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| base.home_dir().join(".local/state"))
            .join("omarchy-drive");
        let runtime = base
            .runtime_dir()
            .map(Path::to_path_buf)
            .unwrap_or_else(std::env::temp_dir)
            .join("omarchy-drive");
        Ok(Self {
            config,
            state,
            runtime,
        })
    }

    pub fn config_file(&self) -> PathBuf {
        self.config.join("config.toml")
    }
    /// Pasta dos tokens em arquivo (fallback sem keyring e origem da migração).
    pub fn tokens_dir(&self) -> PathBuf {
        self.state.join("tokens")
    }
    pub fn pair_db(&self, pair: &str) -> PathBuf {
        self.state.join("pairs").join(format!("{pair}.sqlite"))
    }
    pub fn status_file(&self) -> PathBuf {
        self.runtime.join("status.json")
    }
    pub fn socket(&self) -> PathBuf {
        self.runtime.join("control.sock")
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let s =
            std::fs::read_to_string(path).with_context(|| format!("lendo {}", path.display()))?;
        let mut cfg: Config =
            toml::from_str(&s).with_context(|| format!("config inválida: {}", path.display()))?;
        for p in &mut cfg.pairs {
            p.local = expand_tilde(&p.local);
            p.remote = p.remote.trim_matches('/').to_string();
        }
        Ok(cfg)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, toml::to_string_pretty(self)?)?;
        std::fs::rename(tmp, path)?;
        Ok(())
    }

    pub fn account(&self, name: &str) -> Option<&Account> {
        self.accounts.iter().find(|a| a.name == name)
    }
    pub fn pair(&self, name: &str) -> Option<&SyncPair> {
        self.pairs.iter().find(|p| p.name == name)
    }

    /// Conta já configurada do mesmo provedor com este e-mail.
    pub fn account_by_email(&self, provider: ProviderKind, email: &str) -> Option<&Account> {
        self.accounts.iter().find(|a| {
            a.provider == provider && !a.label.is_empty() && a.label.eq_ignore_ascii_case(email)
        })
    }

    /// Nome único para uma conta nova, derivado do e-mail: a parte antes do
    /// `@` em minúsculas, só letras, dígitos e hífen (`joao`, `joao-2`, ...).
    pub fn account_name_for(&self, email: &str) -> String {
        let base = account_slug(email);
        if self.account(&base).is_none() {
            return base;
        }
        (2..)
            .map(|n| format!("{base}-{n}"))
            .find(|n| self.account(n).is_none())
            .unwrap()
    }
}

fn account_slug(email: &str) -> String {
    let local = email.split('@').next().unwrap_or_default();
    let mut out = String::new();
    for c in local.chars().flat_map(char::to_lowercase) {
        let c = match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            c => c,
        };
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-').to_string();
    if out.is_empty() { "conta".into() } else { out }
}

pub fn expand_tilde(p: &Path) -> PathBuf {
    if let Ok(rest) = p.strip_prefix("~")
        && let Some(base) = directories::BaseDirs::new()
    {
        return base.home_dir().join(rest);
    }
    p.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg_with(names: &[&str]) -> Config {
        let mut c = Config::default();
        for n in names {
            c.accounts.push(Account {
                name: (*n).into(),
                provider: ProviderKind::Gdrive,
                label: format!("{n}@x.com"),
                client_id: None,
            });
        }
        c
    }

    #[test]
    fn nome_da_conta_a_partir_do_email() {
        let c = cfg_with(&[]);
        assert_eq!(c.account_name_for("Joao.Silva@gmail.com"), "joao-silva");
        assert_eq!(c.account_name_for("joão_çá+drive@x.com"), "joao-ca-drive");
        assert_eq!(c.account_name_for("..@x.com"), "conta");
        assert_eq!(c.account_name_for("semarroba"), "semarroba");
    }

    #[test]
    fn config_antiga_sem_modo_vira_espelho() {
        let c: Config = toml::from_str(
            r#"
            [[account]]
            name = "pessoal"
            provider = "gdrive"

            [[pair]]
            name = "drive"
            account = "pessoal"
            local = "/tmp/Drive"
            "#,
        )
        .unwrap();
        let p = &c.pairs[0];
        assert_eq!(p.mode, PairMode::Mirror);
        assert_eq!(p.cache_limit(&c.settings), 10 * 1024 * 1024 * 1024);
        // Espelho não grava o campo: a config continua igual à de antes.
        assert!(!toml::to_string(&c).unwrap().contains("mode"));
    }

    #[test]
    fn modo_sob_demanda_com_limite_proprio() {
        let c: Config = toml::from_str(
            r#"
            [[pair]]
            name = "od"
            account = "a"
            local = "/tmp/Od"
            mode = "on-demand"
            cache_max_bytes = 1000
            "#,
        )
        .unwrap();
        assert_eq!(c.pairs[0].mode, PairMode::OnDemand);
        assert_eq!(c.pairs[0].cache_limit(&c.settings), 1000);
        assert!(
            toml::to_string(&c)
                .unwrap()
                .contains("mode = \"on-demand\"")
        );
    }

    #[test]
    fn nome_em_uso_ganha_sufixo() {
        let c = cfg_with(&["joao", "joao-2"]);
        assert_eq!(c.account_name_for("joao@outro.com"), "joao-3");
    }

    #[test]
    fn conta_existente_pelo_email() {
        let c = cfg_with(&["joao"]);
        assert!(
            c.account_by_email(ProviderKind::Gdrive, "JOAO@x.com")
                .is_some()
        );
        assert!(
            c.account_by_email(ProviderKind::Onedrive, "joao@x.com")
                .is_none()
        );
    }
}
