pub mod delta;
pub mod groups;
pub mod images;
pub mod logs;
pub mod machines;
pub mod register;
pub mod report;
pub mod task;
pub mod tasks;
pub mod unicast;

use crate::config::Config;
use crate::models::{Image, Manifest, ManifestFile};
use crate::state::AppState;
use crate::udpcast::StreamSpec;
use axum::extract::State;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::{Html, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Value};
use std::path::Path;
use tower_http::services::ServeDir;
use tracing::warn;

pub const INDEX_HTML: &str = include_str!("../../static/index.html");

pub fn ok() -> Json<Value> {
    Json(json!({"ok": true}))
}

pub fn err(status: StatusCode, msg: impl Into<String>) -> (StatusCode, Json<Value>) {
    (
        status,
        Json(json!({"ok": false, "error": msg.into()})),
    )
}

async fn auth_middleware(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    if req.method() == Method::GET {
        return Ok(next.run(req).await);
    }
    let provided = req
        .headers()
        .get("x-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if provided != state.config.server.token {
        warn!("rejected request without valid X-Token");
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(next.run(req).await)
}

pub fn build_router(state: AppState) -> Router {
    let boot_dir = state.config.paths.http_root.clone();
    let api = Router::new()
        .route("/register", axum::routing::post(register::register))
        .route("/task", get(task::get_task))
        .route("/report", axum::routing::post(report::report))
        .route("/groups", get(groups::list_groups).post(groups::upsert_group))
        .route("/groups/:name", axum::routing::delete(groups::delete_group))
        .route("/machines", get(machines::list_machines))
        .route("/images", get(images::list_images).post(images::create_image))
        .route("/images/scan", axum::routing::post(images::scan_images))
        .route(
            "/images/upload",
            axum::routing::put(images::upload_image)
                .layer(axum::extract::DefaultBodyLimit::disable()),
        )
        .route("/images/:id/diff", axum::routing::post(images::diff_image))
        .route("/delta/index", axum::routing::post(delta::submit_index))
        .route("/delta/ready", get(delta::delta_ready))
        .route("/tasks", get(tasks::list_tasks).post(tasks::create_task))
        .route("/tasks/one-click", axum::routing::post(tasks::one_click_task))
        .route("/tasks/:id", get(tasks::get_task_detail))
        .route("/tasks/:id/start", axum::routing::post(tasks::start_task))
        .route("/tasks/:id/retry", axum::routing::post(tasks::retry_task))
        .route("/tasks/:id/delta-file", get(unicast::delta_file))
        .route("/images/:id/file/:name", get(unicast::image_file))
        .route("/logs", get(logs::list_logs))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth_middleware,
        ));

    Router::new()
        .route("/", get(|| async { Html(INDEX_HTML) }))
        .route("/health", get(|| async { Json(json!({"ok": true})) }))
        .nest("/api", api)
        .nest_service("/boot", ServeDir::new(boot_dir))
        .with_state(state)
}

pub fn load_manifest(cfg: &Config, image: &Image) -> anyhow::Result<Manifest> {
    let path = Path::new(&image.path).join("manifest.json");
    if path.is_file() {
        let text = std::fs::read_to_string(&path)?;
        return Ok(serde_json::from_str(&text)?);
    }
    let mut files = Vec::new();
    for entry in std::fs::read_dir(&image.path)? {
        let entry = entry?;
        let p = entry.path();
        if p.extension().and_then(|s| s.to_str()) == Some("img") {
            let name = entry.file_name().to_string_lossy().to_string();
            let size = entry.metadata().ok().map(|m| m.len() as i64);
            files.push(ManifestFile {
                name,
                sha256: None,
                size,
            });
        }
    }
    files.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Manifest {
        os: Some(image.os.clone().unwrap_or_else(|| cfg.partition_template.os.clone())),
        disk: cfg.partition_template.disk.clone(),
        alignment: cfg.partition_template.alignment.clone(),
        partitions: cfg.partition_template.partitions.clone(),
        files,
        group: image.group_name.clone(),
        min_disk_bytes: None,
    })
}

pub fn build_streams_for_image(
    cfg: &Config,
    image: &Image,
    manifest: &Manifest,
    port_shift: u16,
) -> Vec<StreamSpec> {
    let mut streams = Vec::new();
    let mut base_idx = 0u16;
    for f in &manifest.files {
        let portbase = if f.name.starts_with("efi") {
            cfg.udpcast.efi_portbase
        } else {
            let p = cfg.udpcast.base_portbase.saturating_add(base_idx);
            base_idx += 1;
            p
        };
        streams.push(StreamSpec {
            name: f.name.clone(),
            file: format!("{}/{}", image.path.trim_end_matches('/'), f.name),
            portbase: portbase.saturating_add(port_shift),
        });
    }
    streams
}
