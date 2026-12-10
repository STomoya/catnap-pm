pub mod docs;
pub mod healthcheck;
pub mod owner;
pub mod seed;
pub mod serve;
pub mod service;
pub mod tls;

use std::io::Write;
use std::path::PathBuf;

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};

use crate::config::{self, Config};
use crate::core::auth::{self, Scope};
use crate::core::store::{OpenOpts, Store};

// v1 has exactly one user, seeded by the initial migration.
const OWNER_USER_ID: i64 = 1;

#[derive(Parser)]
#[command(
    name = "catnap",
    version,
    about = "Lightweight personal project management server"
)]
pub struct Cli {
    #[arg(
        long,
        global = true,
        help = "Path to catnap.toml (or set CATNAP_CONFIG)"
    )]
    pub config: Option<PathBuf>,
    #[arg(long, global = true, help = "Allow binding 0.0.0.0 or [::]")]
    pub allow_any_interface: bool,
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand)]
pub enum Command {
    #[command(about = "Run the server (the default when no command is given)")]
    Serve,
    #[command(about = "Exit 0 if the local server answers /healthz, 1 otherwise")]
    Healthcheck,
    #[command(about = "Mint, list, and revoke API tokens")]
    Token {
        #[command(subcommand)]
        action: TokenCmd,
    },
    #[command(about = "Set the web UI password")]
    SetPassword,
    #[command(about = "Print an argon2id hash of a password; touches no database")]
    HashPassword,
    #[command(about = "Write an online backup of the database (mode 0600)")]
    Backup { path: PathBuf },
    #[command(about = "Sync a project's documents with a local directory over /mcp")]
    Docs {
        #[command(subcommand)]
        action: docs::DocsCmd,
    },
    #[command(about = "Install or remove the macOS LaunchAgent")]
    Service {
        #[command(subcommand)]
        action: ServiceCmd,
    },
    #[command(hide = true)]
    Dev {
        #[command(subcommand)]
        action: DevCmd,
    },
}

#[derive(Subcommand)]
pub enum ServiceCmd {
    #[command(about = "Write and load ~/Library/LaunchAgents/dev.catnap.plist")]
    Install,
    #[command(about = "Unload and remove the LaunchAgent")]
    Uninstall,
}

#[derive(Subcommand)]
pub enum DevCmd {
    #[command(about = "Fill an empty database with the deterministic footprint fixture")]
    Seed {
        #[arg(long, default_value_t = 5000)]
        tasks: usize,
    },
}

#[derive(Subcommand)]
pub enum TokenCmd {
    #[command(about = "Mint a token; the plaintext is shown once")]
    Create {
        #[arg(long)]
        name: String,
        #[arg(long, default_value = "write", value_parser = ["read", "write"])]
        scope: String,
    },
    #[command(about = "List tokens")]
    List,
    #[command(about = "Revoke a token by name")]
    Revoke { name: String },
}

pub async fn run(cli: Cli) -> anyhow::Result<()> {
    if matches!(cli.command, Some(Command::HashPassword)) {
        return hash_password_cmd();
    }
    let env = |k: &str| std::env::var(k).ok();
    // A client command: it may run where no server config exists.
    if let Some(Command::Docs { action }) = cli.command {
        if !docs::run(action, &env).await? {
            bail!("some files were not synced; see the warnings above");
        }
        return Ok(());
    }
    let config_file = config_path(cli.config, &env);
    let cfg = config::load(config_file.as_deref(), &env, cli.allow_any_interface)?;
    match cli.command {
        Some(Command::Token { action }) => token_cmd(&cfg, action).await,
        Some(Command::SetPassword) => set_password_cmd(&cfg).await,
        Some(Command::Backup { path }) => backup_cmd(&cfg, path).await,
        Some(Command::Healthcheck) => healthcheck::run(&cfg),
        Some(Command::Service { action }) => match action {
            ServiceCmd::Install => {
                let allow_any = cli.allow_any_interface
                    || env("CATNAP_ALLOW_ANY_INTERFACE").as_deref() == Some("1");
                service::install(config_file.as_deref(), allow_any)
            }
            ServiceCmd::Uninstall => service::uninstall(),
        },
        Some(Command::Dev {
            action: DevCmd::Seed { tasks },
        }) => {
            let store = Store::open_async(cfg.db_path(), open_opts(&cfg)).await?;
            seed::seed(&store, tasks).await?;
            out(&format!("Seeded {tasks} tasks."))
        }
        Some(Command::Serve) | None => serve::run(&cfg).await,
        Some(Command::HashPassword) => hash_password_cmd(),
        Some(Command::Docs { .. }) => {
            bail!("docs commands are handled before the config is loaded")
        }
    }
}

// The service plist must carry the file the user chose, whether by flag or by CATNAP_CONFIG.
fn config_path(flag: Option<PathBuf>, env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    flag.or_else(|| env("CATNAP_CONFIG").map(PathBuf::from))
}

// Maintenance commands never create the database (a root-run command would leave it root-owned)
// and refuse to run as a user who does not own it.
pub async fn open_maintenance_store(cfg: &Config) -> anyhow::Result<Store> {
    let db = cfg.db_path();
    if !db.exists() {
        bail!(
            "no database at {}; start the server once (catnap serve) to create it, then rerun this command",
            db.display()
        );
    }
    owner::check(&db)?;
    Store::open_async(db.clone(), open_opts(cfg))
        .await
        .with_context(|| format!("opening {}", db.display()))
}

pub fn open_opts(cfg: &Config) -> OpenOpts {
    OpenOpts {
        first_run_timezone: cfg.server.timezone.clone(),
    }
}

async fn token_cmd(cfg: &Config, action: TokenCmd) -> anyhow::Result<()> {
    let store = open_maintenance_store(cfg).await?;
    match action {
        TokenCmd::Create { name, scope } => {
            let t = auth::create_token(&store, OWNER_USER_ID, &name, Scope::parse(&scope)?).await?;
            out(&format!(
                "{}\n\nToken {:?} ({} scope). Store it now; it is not shown again.",
                t.plaintext,
                t.info.name,
                t.info.scope.as_str()
            ))
        }
        TokenCmd::List => token_list(&store).await,
        TokenCmd::Revoke { name } => {
            auth::revoke_token(&store, OWNER_USER_ID, &name).await?;
            out(&format!("Revoked token {name:?}."))
        }
    }
}

async fn token_list(store: &Store) -> anyhow::Result<()> {
    let mut text = format!(
        "{:<40} {:<12} {:<5} {:<24} {:<24} REVOKED",
        "NAME", "PREFIX", "SCOPE", "CREATED", "LAST USED"
    );
    for t in auth::list_tokens(store, OWNER_USER_ID).await? {
        text.push_str(&format!(
            "\n{:<40} {:<12} {:<5} {:<24} {:<24} {}",
            t.name,
            t.prefix,
            t.scope.as_str(),
            t.created_at,
            t.last_used_at.as_deref().unwrap_or("-"),
            t.revoked_at.as_deref().unwrap_or("-")
        ));
    }
    out(&text)
}

async fn set_password_cmd(cfg: &Config) -> anyhow::Result<()> {
    let store = open_maintenance_store(cfg).await?;
    let phc = auth::hash_password(&prompt_new_password()?)?;
    auth::set_password(&store, OWNER_USER_ID, phc).await?;
    out("Password updated.")
}

fn hash_password_cmd() -> anyhow::Result<()> {
    out(&auth::hash_password(&prompt_new_password()?)?)
}

async fn backup_cmd(cfg: &Config, path: PathBuf) -> anyhow::Result<()> {
    let store = open_maintenance_store(cfg).await?;
    store.backup_to(&path).await?;
    out(&format!("Backup written to {}.", path.display()))
}

fn prompt_new_password() -> anyhow::Result<String> {
    let first = rpassword::prompt_password("New password: ")?;
    if first.is_empty() {
        bail!("the password must not be empty");
    }
    if rpassword::prompt_password("Repeat password: ")? != first {
        bail!("the passwords do not match");
    }
    Ok(first)
}

fn out(text: &str) -> anyhow::Result<()> {
    writeln!(std::io::stdout().lock(), "{text}")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_path_flag_then_env() {
        let env = |k: &str| (k == "CATNAP_CONFIG").then(|| "/env/catnap.toml".to_string());
        let none = |_: &str| None;
        assert_eq!(
            config_path(None, &env),
            Some(PathBuf::from("/env/catnap.toml"))
        );
        assert_eq!(
            config_path(Some("/flag.toml".into()), &env),
            Some(PathBuf::from("/flag.toml"))
        );
        assert_eq!(config_path(None, &none), None);
    }

    #[test]
    fn maintenance_refuses_missing_database() {
        let dir = tempfile::TempDir::new().unwrap();
        let data = dir.path().join("data");
        let env = |k: &str| (k == "CATNAP_DATA_DIR").then(|| data.to_string_lossy().into_owned());
        let cfg = config::load(None, &env, false).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let err = rt
            .block_on(open_maintenance_store(&cfg))
            .err()
            .expect("missing db must be refused");
        assert!(err.to_string().contains("start the server once"), "{err}");
        assert!(!data.exists(), "nothing may be created");
    }
}
