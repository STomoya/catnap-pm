pub mod client;
pub mod local;
pub mod pull;
pub mod push;
pub mod state;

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
