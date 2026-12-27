use crate::models::Image;
use crate::routes::{build_streams_for_image, load_manifest};
use crate::state::AppState;
use axum::extract::{Query, State};
use axum::response::IntoResponse;
use axum::Json;
use serde::Deserialize;
use serde_json::json;
use sqlx::Row;

#[derive(Debug, Deserialize)]
pub struct TaskQuery {
    pub mac: String,
}

pub async fn get_task(
    State(state): State<AppState>,
    Query(q): Query<TaskQuery>,
) -> impl IntoResponse {
    let row = sqlx::query(
        r#"SELECT tt.task_id, COALESCE(tt.mode, t.mode) AS mode, t.image_id
           FROM task_targets tt JOIN tasks t ON t.id = tt.task_id
           WHERE tt.mac = ? AND tt.status = 'pending'
           ORDER BY tt.task_id DESC LIMIT 1"#,
    )
    .bind(&q.mac)
    .fetch_optional(&state.pool)
    .await;

    let row = match row {
        Ok(Some(r)) => r,
        Ok(None) => return Json(json!({"pending": false})).into_response(),
        Err(e) => {
            tracing::error!("query pending task failed: {}", e);
            return crate::routes::err(axum::http::StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
                .into_response();
        }
    };

    let task_id: i64 = row.get("task_id");
    let mode: String = row.get("mode");
    let image_id: i64 = row.get("image_id");

    let image = match sqlx::query_as::<_, Image>("SELECT * FROM images WHERE id = ?")
        .bind(image_id)
        .fetch_optional(&state.pool)
        .await
    {
        Ok(Some(i)) => i,
        Ok(None) => {
            return crate::routes::err(
                axum::http::StatusCode::NOT_FOUND,
                format!("image {} not found", image_id),
            )
            .into_response()
        }
        Err(e) => {
            return crate::routes::err(axum::http::StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
                .into_response()
        }
    };

    let manifest = match load_manifest(&state.config, &image) {
        Ok(m) => m,
        Err(e) => {
            return crate::routes::err(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                format!("load manifest failed: {}", e),
            )
            .into_response()
        }
    };
    let streams = build_streams_for_image(&state.config, &image, &manifest);
    let target_version = format!("{}-{}", image.name, image.version);

    Json(json!({
        "pending": true,
        "task_id": task_id,
        "mode": mode,
        "target_version": target_version,
        "manifest": manifest,
        "udp": {
            "base_portbase": state.config.udpcast.base_portbase,
            "efi_portbase": state.config.udpcast.efi_portbase
        },
        "start_timeout": state.config.udpcast.timeout_seconds,
        "delta": {
            "enabled": state.config.delta.enabled && mode == "delta",
            "portbase": state.config.delta.delta_portbase,
            "ready_timeout": state.config.delta.ready_timeout_seconds
        },
        "streams": streams.iter().map(|s| json!({"name": s.name, "portbase": s.portbase})).collect::<Vec<_>>()
    }))
    .into_response()
}
