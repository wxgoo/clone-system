use crate::models::now_iso;
use crate::routes::ok;
use crate::state::AppState;
use axum::extract::State;
use axum::response::IntoResponse;
use axum::Json;
use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct ReportReq {
    pub mac: String,
    pub task_id: i64,
    pub stage: Option<String>,
    pub progress: Option<i64>,
    pub message: Option<String>,
    pub error: Option<String>,
    pub status: Option<String>,
    pub current_image_version: Option<String>,
}

pub async fn report(
    State(state): State<AppState>,
    Json(req): Json<ReportReq>,
) -> impl IntoResponse {
    let ts = now_iso();
    let stage = req.stage.unwrap_or_default();

    // 客户端 delta 失败时自动回退全量：把该目标切回 full 并重新排队
    if stage == "fallback_to_full" {
        let r = sqlx::query(
            r#"UPDATE task_targets
               SET status = 'pending', mode = 'full', stage = 'queued',
                   progress = 0, error = NULL, updated_at = ?
               WHERE task_id = ? AND mac = ?"#,
        )
        .bind(&ts)
        .bind(req.task_id)
        .bind(&req.mac)
        .execute(&state.pool)
        .await;
        if let Err(e) = r {
            return crate::routes::err(axum::http::StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
                .into_response();
        }
        let _ = sqlx::query(
            r#"INSERT INTO events(mac, task_id, stage, message, ts) VALUES (?, ?, ?, ?, ?)"#,
        )
        .bind(&req.mac)
        .bind(req.task_id)
        .bind(&stage)
        .bind(&req.message.unwrap_or_else(|| "delta 失败，已回退全量模式".into()))
        .bind(&ts)
        .execute(&state.pool)
        .await;
        let dir = crate::routes::delta::task_delta_dir(&state, req.task_id);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(crate::routes::delta::delta_package_path(&state, req.task_id));
        let _ = std::fs::remove_file(
            crate::routes::delta::delta_dir(&state).join(format!("task-{}.stats.json", req.task_id)),
        );
        return ok().into_response();
    }

    let progress = req.progress.unwrap_or(0);
    let status = req.status.unwrap_or_else(|| match req.error.as_deref() {
        Some(e) if !e.is_empty() => "failed".to_string(),
        _ if stage == "done" => "done".to_string(),
        _ => "running".to_string(),
    });

    let r = sqlx::query(
        r#"UPDATE task_targets
           SET status = ?, stage = ?, progress = ?, error = ?, target_version = ?, updated_at = ?
           WHERE task_id = ? AND mac = ?"#,
    )
    .bind(&status)
    .bind(&stage)
    .bind(progress)
    .bind(&req.error)
    .bind(&req.current_image_version)
    .bind(&ts)
    .bind(req.task_id)
    .bind(&req.mac)
    .execute(&state.pool)
    .await;
    if let Err(e) = r {
        return crate::routes::err(axum::http::StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
            .into_response();
    }

    let msg = req.message.unwrap_or_else(|| stage.clone());
    let r = sqlx::query(
        r#"INSERT INTO events(mac, task_id, stage, message, ts) VALUES (?, ?, ?, ?, ?)"#,
    )
    .bind(&req.mac)
    .bind(req.task_id)
    .bind(&stage)
    .bind(&msg)
    .bind(&ts)
    .execute(&state.pool)
    .await;
    if let Err(e) = r {
        return crate::routes::err(axum::http::StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
            .into_response();
    }

    if status == "done" {
        let ver = req.current_image_version.clone().unwrap_or_default();
        let _ = sqlx::query(
            r#"UPDATE machines SET status = 'idle', current_image_version = ?, last_seen = ? WHERE mac = ?"#,
        )
        .bind(&ver)
        .bind(&ts)
        .bind(&req.mac)
        .execute(&state.pool)
        .await;
    } else if status == "failed" {
        let _ = sqlx::query(r#"UPDATE machines SET status = 'error', last_seen = ? WHERE mac = ?"#)
            .bind(&ts)
            .bind(&req.mac)
            .execute(&state.pool)
            .await;
    } else {
        let _ = sqlx::query(r#"UPDATE machines SET status = 'cloning', last_seen = ? WHERE mac = ?"#)
            .bind(&ts)
            .bind(&req.mac)
            .execute(&state.pool)
            .await;
    }

    ok().into_response()
}
