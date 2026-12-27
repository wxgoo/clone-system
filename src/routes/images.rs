use crate::models::{now_iso, Image};
use crate::routes::err;
use crate::state::AppState;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use serde::Deserialize;
use serde_json::json;
use sqlx::Row;
use std::path::Path as FsPath;

#[derive(Debug, Deserialize)]
pub struct CreateImageReq {
    pub name: String,
    pub version: String,
    pub os: Option<String>,
    pub path: String,
    pub parent_version: Option<String>,
}

pub async fn list_images(State(state): State<AppState>) -> impl IntoResponse {
    match sqlx::query_as::<_, Image>("SELECT * FROM images ORDER BY id DESC")
        .fetch_all(&state.pool)
        .await
    {
        Ok(rows) => Json(json!(rows)).into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

pub async fn create_image(
    State(state): State<AppState>,
    Json(req): Json<CreateImageReq>,
) -> impl IntoResponse {
    if req.name.trim().is_empty() || req.version.trim().is_empty() {
        return err(StatusCode::BAD_REQUEST, "name and version are required").into_response();
    }
    if !FsPath::new(&req.path).is_dir() {
        return err(
            StatusCode::BAD_REQUEST,
            format!("image directory does not exist: {}", req.path),
        )
        .into_response();
    }

    let parent_id = match &req.parent_version {
        Some(pv) => {
            let row = sqlx::query("SELECT id FROM images WHERE version = ?")
                .bind(pv)
                .fetch_optional(&state.pool)
                .await;
            match row {
                Ok(Some(r)) => Some(r.get::<i64, _>("id")),
                Ok(None) => {
                    return err(
                        StatusCode::BAD_REQUEST,
                        format!("parent_version {} not found", pv),
                    )
                    .into_response()
                }
                Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
            }
        }
        None => None,
    };

    let os = req.os.unwrap_or_else(|| state.config.partition_template.os.clone());
    let ts = now_iso();
    let manifest_json = std::fs::read_to_string(FsPath::new(&req.path).join("manifest.json")).ok();
    let sha256 = manifest_json.as_ref().and_then(|m| {
        serde_json::from_str::<serde_json::Value>(m)
            .ok()
            .and_then(|v| v.get("sha256").and_then(|s| s.as_str()).map(|s| s.to_string()))
    });

    let res = sqlx::query(
        r#"INSERT INTO images(name, version, parent_id, base_image_id, os, path,
                              manifest_json, sha256, created_at)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)"#,
    )
    .bind(&req.name)
    .bind(&req.version)
    .bind(parent_id)
    .bind(parent_id)
    .bind(&os)
    .bind(&req.path)
    .bind(&manifest_json)
    .bind(&sha256)
    .bind(&ts)
    .execute(&state.pool)
    .await;

    match res {
        Ok(r) => {
            let id = r.last_insert_rowid();
            Json(json!({"ok": true, "id": id})).into_response()
        }
        Err(e) => err(StatusCode::CONFLICT, e.to_string()).into_response(),
    }
}

pub async fn diff_image(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> impl IntoResponse {
    let image = sqlx::query_as::<_, Image>("SELECT * FROM images WHERE id = ?")
        .bind(id)
        .fetch_optional(&state.pool)
        .await;
    let image = match image {
        Ok(Some(i)) => i,
        Ok(None) => return err(StatusCode::NOT_FOUND, "image not found").into_response(),
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let cdc = match crate::routes::delta::load_cdc_manifest(&image) {
        Ok(c) => c,
        Err(e) => return err(StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    };
    let store = FsPath::new(&image.path).join(&cdc.chunk_dir);
    let mut parts = Vec::new();
    for (&pidx, rel) in &cdc.indexes {
        let p = FsPath::new(&image.path).join(rel);
        match crate::cdc::read_index_file(&p) {
            Ok((header, chunks)) => parts.push(json!({
                "partition": pidx,
                "size": header.size,
                "sha256": header.sha256,
                "chunks": chunks.len()
            })),
            Err(e) => {
                return err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("read CDC index {}: {}", p.display(), e),
                )
                .into_response()
            }
        }
    }
    Json(json!({
        "ok": true,
        "image_id": id,
        "format": cdc.format,
        "params": cdc.params,
        "chunk_dir": store.to_string_lossy().replace('\\', "/"),
        "chunk_store_ready": store.is_dir(),
        "partitions": parts
    }))
    .into_response()
}
