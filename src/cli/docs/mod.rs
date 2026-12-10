pub mod client;
pub mod local;
pub mod pull;
pub mod push;
pub mod state;

use std::path::PathBuf;

use clap::Subcommand;

#[derive(Subcommand)]
pub enum DocsCmd {
    #[command(about = "Write the project's documents into DIR (never deletes local files)")]
    Pull(Args),
    #[command(about = "Upload files in DIR that changed since the last pull or push")]
    Push(Args),
}

#[derive(clap::Args)]
pub struct Args {
    #[arg(help = "Project key, e.g. CAT")]
    pub project: String,
    pub dir: PathBuf,
    #[arg(
        long,
        env = "CATNAP_URL",
        default_value = "http://127.0.0.1:8787",
        help = "Server base URL"
    )]
    pub url: String,
    #[arg(
        long,
        help = "Pull: overwrite local edits. Push: overwrite server changes"
    )]
    pub force: bool,
}

#[derive(Debug, Default)]
pub struct Report {
    pub written: Vec<String>,
    pub unchanged: Vec<String>,
    pub skipped: Vec<(String, String)>,
}

impl Report {
    pub fn ok(&self) -> bool {
        self.skipped.is_empty()
    }
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> anyhow::Result<T> {
    tokio::task::spawn_blocking(f).await?
}

// `Ok(false)` means some files were skipped, which the CLI turns into exit status 1.
pub async fn run(cmd: DocsCmd, env: &dyn Fn(&str) -> Option<String>) -> anyhow::Result<bool> {
    let token = client::resolve_token(env)?;
    let (pulling, a) = match cmd {
        DocsCmd::Pull(a) => (true, a),
        DocsCmd::Push(a) => (false, a),
    };
    let c = client::DocsClient::connect(&a.url, &token).await?;
    let report = if pulling {
        pull::pull(&c, &a.project, &a.dir, a.force).await?
    } else {
        push::push(&c, &a.project, &a.dir, a.force).await?
    };
    for (path, why) in &report.skipped {
        tracing::warn!("{path}: {why}");
    }
    tracing::info!(
        "{}: {} written, {} unchanged, {} skipped",
        if pulling { "pull" } else { "push" },
        report.written.len(),
        report.unchanged.len(),
        report.skipped.len()
    );
    Ok(report.ok())
}
