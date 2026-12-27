use crate::config::Config;
use sqlx::SqlitePool;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::process::Child;
use tokio::sync::Mutex;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub pool: SqlitePool,
    pub udp: Arc<Mutex<HashMap<i64, Vec<Child>>>>,
    pub delta_lock: Arc<Mutex<()>>,
}

impl AppState {
    pub fn new(config: Config, pool: SqlitePool) -> Self {
        Self {
            config: Arc::new(config),
            pool,
            udp: Arc::new(Mutex::new(HashMap::new())),
            delta_lock: Arc::new(Mutex::new(())),
        }
    }
}
