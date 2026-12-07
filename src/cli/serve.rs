use anyhow::Context;
use tokio::net::TcpListener;

use crate::cli::open_opts;
use crate::config::Config;
use crate::core::auth;
use crate::core::store::Store;
use crate::web;

pub async fn run(cfg: &Config) -> anyhow::Result<()> {
    let db = cfg.db_path();
    let store = Store::open_async(db.clone(), open_opts(cfg))
        .await
        .with_context(|| format!("opening {}", db.display()))?;
    if let Some(phc) = &cfg.auth.password_hash {
        auth::bootstrap_password(&store, phc).await?;
    }
    let listener = TcpListener::bind(&cfg.server.bind)
        .await
        .with_context(|| format!("binding {}", cfg.server.bind))?;
    tracing::info!("listening on {}", listener.local_addr()?);
    axum::serve(listener, web::router(store, cfg)?)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

async fn shutdown_signal() {
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending().await,
        }
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = terminate => {}
    }
}
