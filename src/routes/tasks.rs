use crate::models::{now_iso, Image, Task, TaskTarget};
use crate::routes::{build_streams_for_image, err, load_manifest, ok};
use crate::state::AppState;
use crate::udpcast::{self, StreamSpec};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use serde::Deserialize;
use serde_json::json;
use sqlx::Row;
use std::collections::HashSet;
use std::path::Path as FsPath;

#[derive(Debug, Deserialize)]
pub struct CreateTaskReq {
    pub image_name: String,
    pub image_version: String,
    pub targets: Vec<String>,
    pub mode: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct RetryReq {
    pub targets: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
pub struct StartReq {
    pub min_receivers: Option<usize>,
}

struct Bundle {
    streams: Vec<(StreamSpec, usize)>,
}

async fn pending_counts(state: &AppState, task_id: i64) -> anyhow::Result<(usize, usize)> {
    let rows = sqlx::query(
        "SELECT COALESCE(mode, 'full') AS mode, COUNT(*) AS n FROM task_targets WHERE task_id = ? AND status = 'pending' GROUP BY mode",
    )
    .bind(task_id)
    .fetch_all(&state.pool)
    .await?;
    let mut delta = 0usize;
    let mut full = 0usize;
    for r in rows {
        let m: String = r.get("mode");
        let n: i64 = r.get("n");
        if m == "delta" {
            delta = n as usize;
        } else {
            full += n as usize;
        }
    }
    Ok((delta, full))
}

async fn load_bundle(
    state: &AppState,
    task_id: i64,
    min_receivers: Option<usize>,
) -> anyhow::Result<Bundle> {
    let task = sqlx::query_as::<_, Task>("SELECT * FROM tasks WHERE id = ?")
        .bind(task_id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| anyhow::anyhow!("task {} not found", task_id))?;
    let image = sqlx::query_as::<_, Image>("SELECT * FROM images WHERE id = ?")
        .bind(task.image_id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| anyhow::anyhow!("image {} not found", task.image_id))?;
    let (delta_count, full_count) = pending_counts(state, task_id).await?;
    let floor = min_receivers.unwrap_or(0);
    let mut streams = Vec::new();

    if delta_count > 0 {
        let pkg = crate::routes::delta::delta_package_path(state, task_id);
        if !pkg.is_file() {
            anyhow::bail!("delta package not ready; wait for all clients to submit .idx");
        }
        streams.push((
            StreamSpec {
                name: format!("task-{}.delta", task_id),
                file: pkg.to_string_lossy().to_string(),
                portbase: state.config.delta.delta_portbase,
            },
            delta_count.max(floor),
        ));
    }
    if full_count > 0 {
        let manifest = load_manifest(&state.config, &image)?;
        for s in build_streams_for_image(&state.config, &image, &manifest) {
            streams.push((s, full_count.max(floor)));
        }
    }
    if streams.is_empty() {
        anyhow::bail!("no pending targets to send");
    }
    Ok(Bundle { streams })
}

pub async fn list_tasks(State(state): State<AppState>) -> impl IntoResponse {
    let rows = sqlx::query(
        r#"SELECT t.*, i.name AS image_name, i.version AS image_version
           FROM tasks t LEFT JOIN images i ON i.id = t.image_id
           ORDER BY t.id DESC LIMIT 200"#,
    )
    .fetch_all(&state.pool)
    .await;

    match rows {
        Ok(rows) => {
            let items: Vec<serde_json::Value> = rows
                .iter()
                .map(|r| {
                    json!({
                        "id": r.get::<i64, _>("id"),
                        "image_id": r.get::<i64, _>("image_id"),
                        "image_name": r.get::<Option<String>, _>("image_name"),
                        "image_version": r.get::<Option<String>, _>("image_version"),
                        "mode": r.get::<String, _>("mode"),
                        "status": r.get::<String, _>("status"),
                        "created_at": r.get::<Option<String>, _>("created_at"),
                        "started_at": r.get::<Option<String>, _>("started_at"),
                        "finished_at": r.get::<Option<String>, _>("finished_at")
                    })
                })
                .collect();
            Json(json!(items)).into_response()
        }
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

pub async fn create_task(
    State(state): State<AppState>,
    Json(req): Json<CreateTaskReq>,
) -> impl IntoResponse {
    let mode = req.mode.unwrap_or_else(|| "full".to_string());
    if mode != "full" && mode != "delta" {
        return err(StatusCode::BAD_REQUEST, "mode must be full or delta").into_response();
    }
    if mode == "delta" && !state.config.delta.enabled {
        return err(StatusCode::BAD_REQUEST, "delta 模式未启用（config.yaml delta.enabled）")
            .into_response();
    }
    if req.targets.is_empty() {
        return err(StatusCode::BAD_REQUEST, "targets must not be empty").into_response();
    }

    let image = match sqlx::query_as::<_, Image>(
        "SELECT * FROM images WHERE name = ? AND version = ?",
    )
    .bind(&req.image_name)
    .bind(&req.image_version)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(Some(i)) => i,
        Ok(None) => {
            return err(
                StatusCode::NOT_FOUND,
                format!("image {}-{} not found", req.image_name, req.image_version),
            )
            .into_response()
        }
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };

    let manifest = match load_manifest(&state.config, &image) {
        Ok(m) => m,
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    if manifest.files.is_empty() {
        return err(
            StatusCode::BAD_REQUEST,
            "image directory has no .img files or manifest.json",
        )
        .into_response();
    }
    for f in &manifest.files {
        let p = FsPath::new(&image.path).join(&f.name);
        if !p.is_file() {
            return err(
                StatusCode::BAD_REQUEST,
                format!("image file missing: {}", p.display()),
            )
            .into_response();
        }
    }
    if mode == "delta" {
        match crate::routes::delta::load_cdc_manifest(&image) {
            Ok(cdc) => {
                let store = FsPath::new(&image.path).join(&cdc.chunk_dir);
                if !store.is_dir() {
                    return err(
                        StatusCode::BAD_REQUEST,
                        "CDC 块仓库缺失：请先在母机用 make-image.sh 生成 cdc 索引与 chunks",
                    )
                    .into_response();
                }
                for rel in cdc.indexes.values() {
                    if !FsPath::new(&image.path).join(rel).is_file() {
                        return err(
                            StatusCode::BAD_REQUEST,
                            format!("CDC 索引缺失: {}", rel),
                        )
                        .into_response();
                    }
                }
            }
            Err(e) => return err(StatusCode::BAD_REQUEST, e.to_string()).into_response(),
        }
    }

    let ts = now_iso();
    let insert = sqlx::query(
        r#"INSERT INTO tasks(image_id, mode, status, created_at) VALUES (?, ?, 'created', ?)"#,
    )
    .bind(image.id)
    .bind(&mode)
    .bind(&ts)
    .execute(&state.pool)
    .await;
    let task_id = match insert {
        Ok(r) => r.last_insert_rowid(),
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };

    let mut seen = HashSet::new();
    for mac in &req.targets {
        let mac = mac.trim().to_lowercase();
        if mac.is_empty() || !seen.insert(mac.clone()) {
            continue;
        }
        let _ = sqlx::query(
            r#"INSERT OR IGNORE INTO machines(mac, status, last_seen) VALUES (?, 'idle', ?)"#,
        )
        .bind(&mac)
        .bind(&ts)
        .execute(&state.pool)
        .await;
        if let Err(e) = sqlx::query(
            r#"INSERT INTO task_targets(task_id, mac, status, mode, progress, updated_at)
               VALUES (?, ?, 'pending', ?, 0, ?)"#,
        )
        .bind(task_id)
        .bind(&mac)
        .bind(&mode)
        .bind(&ts)
        .execute(&state.pool)
        .await
        {
            return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
        }
    }

    Json(json!({"ok": true, "task_id": task_id})).into_response()
}

pub async fn get_task_detail(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> impl IntoResponse {
    let task = match sqlx::query_as::<_, Task>("SELECT * FROM tasks WHERE id = ?")
        .bind(id)
        .fetch_optional(&state.pool)
        .await
    {
        Ok(Some(t)) => t,
        Ok(None) => return err(StatusCode::NOT_FOUND, "task not found").into_response(),
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let targets = match sqlx::query_as::<_, TaskTarget>(
        "SELECT * FROM task_targets WHERE task_id = ? ORDER BY mac ASC",
    )
    .bind(id)
    .fetch_all(&state.pool)
    .await
    {
        Ok(t) => t,
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let stats_path = crate::routes::delta::delta_dir(&state).join(format!("task-{}.stats.json", id));
    let delta_stats = std::fs::read_to_string(&stats_path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
    Json(json!({"task": task, "targets": targets, "delta_stats": delta_stats})).into_response()
}

pub async fn start_task(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    body: Option<Json<StartReq>>,
) -> impl IntoResponse {
    let floor = body.and_then(|b| b.0.min_receivers);
    let bundle = match load_bundle(&state, id, floor).await {
        Ok(b) => b,
        Err(e) => return err(StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    };
    let receivers: usize = bundle.streams.iter().map(|(_, n)| *n).max().unwrap_or(0);
    if let Err(e) = udpcast::start_task(&state, id, bundle.streams).await {
        return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
    }
    let ts = now_iso();
    let _ = sqlx::query("UPDATE tasks SET status = 'running', started_at = COALESCE(started_at, ?) WHERE id = ?")
        .bind(&ts)
        .bind(id)
        .execute(&state.pool)
        .await;
    Json(json!({"ok": true, "task_id": id, "receivers": receivers})).into_response()
}

pub async fn retry_task(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(req): Json<RetryReq>,
) -> impl IntoResponse {
    let targets = match req.targets {
        Some(t) => t.iter().map(|m| m.trim().to_lowercase()).collect::<Vec<_>>(),
        None => match sqlx::query(
            "SELECT mac FROM task_targets WHERE task_id = ? AND status = 'failed'",
        )
        .bind(id)
        .fetch_all(&state.pool)
        .await
        {
            Ok(rows) => rows.iter().map(|r| r.get::<String, _>("mac")).collect::<Vec<_>>(),
            Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
        },
    };
    if targets.is_empty() {
        return err(StatusCode::BAD_REQUEST, "no targets to retry").into_response();
    }

    let ts = now_iso();
    for mac in &targets {
        if let Err(e) = sqlx::query(
            r#"UPDATE task_targets
               SET status = 'pending', stage = 'queued', progress = 0, error = NULL, updated_at = ?
               WHERE task_id = ? AND mac = ?"#,
        )
        .bind(&ts)
        .bind(id)
        .bind(mac)
        .execute(&state.pool)
        .await
        {
            return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
        }
    }

    let bundle = match load_bundle(&state, id, None).await {
        Ok(b) => b,
        Err(e) => return err(StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    };
    if let Err(e) = udpcast::start_task(&state, id, bundle.streams).await {
        return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
    }
    let _ = sqlx::query("UPDATE tasks SET status = 'running', finished_at = NULL WHERE id = ?")
        .bind(id)
        .execute(&state.pool)
        .await;

    ok().into_response()
}
