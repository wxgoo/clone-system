use crate::models::Event;
use crate::state::AppState;
use axum::extract::{Query, State};
use axum::response::IntoResponse;
use axum::Json;
use serde::Deserialize;
use serde_json::json;

#[derive(Debug, Deserialize)]
pub struct LogQuery {
    pub mac: Option<String>,
    pub task_id: Option<i64>,
    pub limit: Option<i64>,
}

pub async fn list_logs(
    State(state): State<AppState>,
    Query(q): Query<LogQuery>,
) -> impl IntoResponse {
    let limit = q.limit.unwrap_or(200).clamp(1, 1000);
    let rows = sqlx::query_as::<_, Event>(
        r#"SELECT * FROM events
           WHERE (? IS NULL OR mac = ?) AND (? IS NULL OR task_id = ?)
           ORDER BY id DESC LIMIT ?"#,
    )
    .bind(&q.mac)
    .bind(&q.mac)
    .bind(q.task_id)
    .bind(q.task_id)
    .bind(limit)
    .fetch_all(&state.pool)
    .await;

    match rows {
        Ok(r) => Json(json!(r)).into_response(),
        Err(e) => crate::routes::err(axum::http::StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
            .into_response(),
    }
}
