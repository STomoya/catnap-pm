use anyhow::Context;
use tokio::net::TcpListener;

use crate::cli::{open_opts, tls};
use crate::config::Config;
use crate::core::store::Store;
use crate::core::{auth, idempotency, sessions};
use crate::web;

pub async fn run(cfg: &Config) -> anyhow::Result<()> {
    let db = cfg.db_path();
    let store = Store::open_async(db.clone(), open_opts(cfg))
        .await
        .with_context(|| format!("opening {}", db.display()))?;
    if let Some(phc) = &cfg.auth.password_hash {
        auth::bootstrap_password(&store, phc).await?;
    }
    spawn_purges(store.clone());
    let tls = match (&cfg.server.tls_cert, &cfg.server.tls_key) {
        (Some(cert), Some(key)) => Some(tls::server_config(cert, key)?),
        _ => None,
    };
    let listener = TcpListener::bind(&cfg.server.bind)
        .await
        .with_context(|| format!("binding {}", cfg.server.bind))?;
    let scheme = if tls.is_some() { "https" } else { "http" };
    tracing::info!("listening on {scheme}://{}", listener.local_addr()?);
    let github = crate::github::Client::from_env(&cfg.github)?;
    let syncer = std::sync::Arc::new(crate::github::Syncer::new(
        store.clone(),
        github,
        &cfg.github,
    ));
    let every =
        std::time::Duration::from_secs(60 * u64::from(cfg.github.poll_interval_minutes.max(1)));
    crate::github::spawn_worker(syncer.clone(), every);
    let app = web::router_with(store, cfg, syncer)?;
    match tls {
        Some(tls) => tls::serve(listener, app, tls, shutdown_signal()).await?,
        None => {
            axum::serve(listener, app)
                .with_graceful_shutdown(shutdown_signal())
                .await?;
        }
    }
    Ok(())
}

fn spawn_purges(store: Store) {
    tokio::spawn(async move {
        let mut every_hour = tokio::time::interval(std::time::Duration::from_secs(3600));
        loop {
            every_hour.tick().await;
            if let Err(e) = idempotency::purge_expired(&store).await {
                tracing::warn!("purging expired idempotency keys failed: {e}");
            }
            if let Err(e) = sessions::purge_expired(&store, jiff::Timestamp::now()).await {
                tracing::warn!("purging expired sessions failed: {e}");
            }
        }
    });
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
