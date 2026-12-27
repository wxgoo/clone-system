//! CDC 增量同传索引上报与 delta 包生成。
//!
//! 流程（借鉴 FOG 的「按块 diff + 相邻缺失块合并 + 校验失败回退全量」）：
//! 1. 目标机在 initramfs 中用 clone-cdc 扫描本地分区，POST .idx 到 /api/delta/index
//! 2. 服务端等齐所有 delta 目标的索引后，求差异块并集，生成单个 delta 包
//! 3. 单流 udpcast 组播 delta 包；每台客户端按自己的本地 idx 只写需要的块
//! 4. 任一步失败，客户端上报 fallback_to_full，自动切回全量组播

use crate::cdc::{
    plan_union, read_index, read_index_file, write_delta_package, Chunk, CdcParams, DeltaHeader,
    DELTA_VERSION, FORMAT,
};
use crate::models::{Image, Task, TaskTarget};
use crate::routes::err;
use crate::state::AppState;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use serde::Deserialize;
use serde_json::json;
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use std::io::BufReader;
use std::path::{Path, PathBuf};

#[derive(Debug, Deserialize)]
pub struct IndexQuery {
    pub mac: String,
    pub task_id: i64,
    pub partition: u32,
}

#[derive(Debug, Deserialize)]
pub struct ReadyQuery {
    pub mac: String,
    pub task_id: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CdcManifest {
    pub format: u32,
    pub params: CdcParams,
    pub index_dir: String,
    pub chunk_dir: String,
    pub indexes: HashMap<u32, String>,
}

pub fn delta_dir(state: &AppState) -> PathBuf {
    let base = Path::new(&state.config.paths.images_dir)
        .parent()
        .unwrap_or(Path::new("/opt/clone"));
    base.join("deltas")
}

pub fn task_delta_dir(state: &AppState, task_id: i64) -> PathBuf {
    delta_dir(state).join(format!("task-{}", task_id))
}

pub fn delta_package_path(state: &AppState, task_id: i64) -> PathBuf {
    delta_dir(state).join(format!("task-{}.delta", task_id))
}

pub fn safe_mac(mac: &str) -> String {
    mac.chars()
        .map(|c| if c.is_ascii_hexdigit() { c } else { '_' })
        .collect()
}

pub fn local_idx_path(state: &AppState, task_id: i64, mac: &str, partition: u32) -> PathBuf {
    task_delta_dir(state, task_id).join(format!("{}.p{}.idx", safe_mac(mac), partition))
}

pub fn load_cdc_manifest(image: &Image) -> anyhow::Result<CdcManifest> {
    let path = Path::new(&image.path).join("manifest.json");
    let text = std::fs::read_to_string(&path)?;
    let v: serde_json::Value = serde_json::from_str(&text)?;
    let cdc = v
        .get("cdc")
        .ok_or_else(|| anyhow::anyhow!("image {} has no CDC index; run make-image.sh first", image.name))?;
    let m: CdcManifest = serde_json::from_value(cdc.clone())?;
    if m.format != FORMAT {
        anyhow::bail!("unsupported CDC manifest format: {}", m.format);
    }
    m.params.validate()?;
    if m.indexes.is_empty() {
        anyhow::bail!("CDC manifest has no partition indexes");
    }
    Ok(m)
}

async fn load_delta_task(
    state: &AppState,
    task_id: i64,
) -> anyhow::Result<(Task, Image, CdcManifest)> {
    let task = sqlx::query_as::<_, Task>("SELECT * FROM tasks WHERE id = ?")
        .bind(task_id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| anyhow::anyhow!("task {} not found", task_id))?;
    if task.mode != "delta" {
        anyhow::bail!("task {} is not a delta task", task_id);
    }
    let image = sqlx::query_as::<_, Image>("SELECT * FROM images WHERE id = ?")
        .bind(task.image_id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| anyhow::anyhow!("image {} not found", task.image_id))?;
    let cdc = load_cdc_manifest(&image)?;
    Ok((task, image, cdc))
}

async fn pending_delta_targets(state: &AppState, task_id: i64) -> anyhow::Result<Vec<String>> {
    let rows = sqlx::query(
        "SELECT mac FROM task_targets WHERE task_id = ? AND status = 'pending' AND mode = 'delta' ORDER BY mac",
    )
    .bind(task_id)
    .fetch_all(&state.pool)
    .await?;
    Ok(rows.iter().map(|r| r.get::<String, _>("mac")).collect())
}

pub async fn submit_index(
    State(state): State<AppState>,
    Query(q): Query<IndexQuery>,
    body: String,
) -> impl IntoResponse {
    if !state.config.delta.enabled {
        return err(StatusCode::NOT_IMPLEMENTED, "delta 模式未启用").into_response();
    }
    let mac = q.mac.trim().to_lowercase();
    if mac.is_empty() || body.len() as u64 > state.config.delta.max_index_bytes {
        return err(StatusCode::BAD_REQUEST, "invalid mac or oversized index").into_response();
    }
    let (_, _, cdc) = match load_delta_task(&state, q.task_id).await {
        Ok(v) => v,
        Err(e) => return err(StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    };
    if !cdc.indexes.contains_key(&q.partition) {
        return err(
            StatusCode::BAD_REQUEST,
            format!("partition {} has no CDC index", q.partition),
        )
        .into_response();
    }
    let target: Option<TaskTarget> =
        match sqlx::query_as::<_, TaskTarget>("SELECT * FROM task_targets WHERE task_id = ? AND mac = ?")
            .bind(q.task_id)
            .bind(&mac)
            .fetch_optional(&state.pool)
            .await
        {
            Ok(t) => t,
            Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
        };
    match target {
        Some(t)
            if t.mode.as_deref() == Some("delta")
                && t.status == "pending" => {}
        _ => {
            return err(
                StatusCode::FORBIDDEN,
                "mac is not a pending delta target of this task",
            )
            .into_response()
        }
    }
    if let Err(e) = read_index(BufReader::new(body.as_bytes())) {
        return err(StatusCode::BAD_REQUEST, format!("invalid .idx: {}", e)).into_response();
    }
    let dir = task_delta_dir(&state, q.task_id);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
    }
    let path = local_idx_path(&state, q.task_id, &mac, q.partition);
    if let Err(e) = std::fs::write(&path, body) {
        return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
    }
    let received = cdc
        .indexes
        .keys()
        .filter(|p| local_idx_path(&state, q.task_id, &mac, **p).is_file())
        .count();
    Json(json!({
        "ok": true,
        "received": received,
        "expected": cdc.indexes.len()
    }))
    .into_response()
}

/// 生成指定任务的 delta 包：汇总所有 delta 目标机的差异块并集，
/// 返回 (delta_bytes, full_bytes, missing_chunks, total_chunks, extents)。
pub fn build_task_delta_package(
    state: &AppState,
    task_id: i64,
    image: &Image,
    cdc: &CdcManifest,
    macs: &[String],
) -> anyhow::Result<(u64, u64, u64, u64, u64)> {
    let mut target_chunks: HashMap<u32, Vec<Chunk>> = HashMap::new();
    let mut full_bytes = 0u64;
    let mut total_chunks = 0u64;
    for (&pidx, rel) in &cdc.indexes {
        let p = Path::new(&image.path).join(rel);
        let (header, chunks) = read_index_file(&p)?;
        full_bytes += header.size;
        total_chunks += chunks.len() as u64;
        target_chunks.insert(pidx, chunks);
    }
    let mut local_indexes = Vec::new();
    for mac in macs {
        let mut by_part = HashMap::new();
        for &pidx in cdc.indexes.keys() {
            let (_, chunks) = read_index_file(&local_idx_path(state, task_id, mac, pidx))?;
            by_part.insert(pidx, chunks.into_iter().map(|c| c.sha256).collect::<HashSet<_>>());
        }
        local_indexes.push(by_part);
    }
    let refs: HashMap<u32, &[Chunk]> = target_chunks
        .iter()
        .map(|(&k, v)| (k, v.as_slice()))
        .collect();
    let (items, extents) = plan_union(&refs, &local_indexes);
    let missing_chunks = items.len() as u64;
    let delta_bytes: u64 = items.iter().map(|(_, c)| c.length).sum();
    let store = Path::new(&image.path).join(&cdc.chunk_dir);
    let header = DeltaHeader {
        format: FORMAT,
        version: DELTA_VERSION,
        target_version: format!("{}-{}", image.name, image.version),
        params: cdc.params.clone(),
        total_chunks,
        missing_chunks,
        extents,
    };
    let out = delta_package_path(state, task_id);
    let tmp = out.with_extension("delta.tmp");
    let mut w = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
    write_delta_package(&mut w, &header, &items, &store)?;
    drop(w);
    std::fs::rename(&tmp, &out)?;
    Ok((delta_bytes, full_bytes, missing_chunks, total_chunks, extents))
}

pub async fn delta_ready(
    State(state): State<AppState>,
    Query(q): Query<ReadyQuery>,
) -> impl IntoResponse {
    if !state.config.delta.enabled {
        return err(StatusCode::NOT_IMPLEMENTED, "delta 模式未启用").into_response();
    }
    let mac = q.mac.trim().to_lowercase();
    let (_, image, cdc) = match load_delta_task(&state, q.task_id).await {
        Ok(v) => v,
        Err(e) => return err(StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    };
    let targets = match pending_delta_targets(&state, q.task_id).await {
        Ok(t) => t,
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    if !targets.contains(&mac) {
        return err(
            StatusCode::FORBIDDEN,
            "mac is not a pending delta target of this task",
        )
        .into_response();
    }
    let waiting: Vec<String> = targets
        .iter()
        .filter(|m| {
            cdc.indexes
                .keys()
                .any(|p| !local_idx_path(&state, q.task_id, m, *p).is_file())
        })
        .cloned()
        .collect();
    if !waiting.is_empty() {
        return Json(json!({
            "ready": false,
            "waiting": waiting.len(),
            "received": targets.len() - waiting.len(),
            "expected": targets.len()
        }))
        .into_response();
    }
    let _guard = state.delta_lock.lock().await;
    // 包已存在且任务仍在同一批索引下则直接复用
    let pkg = delta_package_path(&state, q.task_id);
    if !pkg.is_file() {
        match build_task_delta_package(&state, q.task_id, &image, &cdc, &targets) {
            Ok(stats) => write_stats(&state, q.task_id, stats),
            Err(e) => {
                return err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("build delta failed: {}", e),
                )
                .into_response()
            }
        }
    }
    let delta_bytes = std::fs::metadata(&pkg).map(|m| m.len()).unwrap_or(0);
    let stats_path = delta_dir(&state).join(format!("task-{}.stats.json", q.task_id));
    let stats: serde_json::Value = std::fs::read_to_string(&stats_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}));
    let shift: i64 = sqlx::query_scalar("SELECT COALESCE(port_shift, 0) FROM tasks WHERE id = ?")
        .bind(q.task_id)
        .fetch_optional(&state.pool)
        .await
        .ok()
        .flatten()
        .unwrap_or(0);
    Json(json!({
        "ready": true,
        "stream": {
            "name": format!("task-{}.delta", q.task_id),
            "portbase": state.config.delta.delta_portbase.saturating_add(shift.max(0) as u16)
        },
        "delta_bytes": delta_bytes,
        "stats": stats
    }))
    .into_response()
}

pub fn write_stats(state: &AppState, task_id: i64, stats: (u64, u64, u64, u64, u64)) {
    let (delta_bytes, full_bytes, missing_chunks, total_chunks, extents) = stats;
    let saving_pct = if full_bytes == 0 {
        0.0
    } else {
        ((1.0 - delta_bytes as f64 / full_bytes as f64) * 100.0).max(0.0)
    };
    let v = json!({
        "delta_bytes": delta_bytes,
        "full_bytes": full_bytes,
        "missing_chunks": missing_chunks,
        "total_chunks": total_chunks,
        "extents": extents,
        "saving_pct": (saving_pct * 10.0).round() / 10.0
    });
    let p = delta_dir(state).join(format!("task-{}.stats.json", task_id));
    let _ = std::fs::create_dir_all(p.parent().unwrap_or(Path::new("/tmp")));
    let _ = std::fs::write(p, v.to_string());
}

