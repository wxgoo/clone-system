use anyhow::Context;
use clone_server::config::Config;
use clone_server::{config, db, routes};
use clone_server::state::AppState;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let cfg_path = std::env::var("CLONE_CONFIG").unwrap_or_else(|_| "config/config.yaml".into());
    let cfg = Config::load(&cfg_path)
        .with_context(|| format!("load config from {}", cfg_path))?;
    config::ensure_dirs(&cfg)?;

    let base_dir = std::path::Path::new(&cfg.paths.images_dir)
        .parent()
        .unwrap_or(std::path::Path::new("/opt/clone"));
    let db_url = std::env::var("CLONE_DB")
        .unwrap_or_else(|_| format!("sqlite://{}/clone.db", base_dir.display()));
    let pool = db::init_pool(&db_url).await.context("init sqlite database")?;

    let state = AppState::new(cfg.clone(), pool);
    let addr = format!("{}:{}", cfg.server.host, cfg.server.port);
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .with_context(|| format!("bind {}", addr))?;
    let app = routes::build_router(state);

    tracing::info!("clone-server listening on {} (config={})", addr, cfg_path);
    axum::serve(listener, app).await?;
    Ok(())
}
