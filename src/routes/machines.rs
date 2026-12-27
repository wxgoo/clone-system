use crate::models::Machine;
use crate::state::AppState;
use axum::extract::State;
use axum::response::IntoResponse;
use axum::Json;
use serde_json::json;

pub async fn list_machines(State(state): State<AppState>) -> impl IntoResponse {
    match sqlx::query_as::<_, Machine>(
        "SELECT * FROM machines ORDER BY last_seen DESC, mac ASC",
    )
    .fetch_all(&state.pool)
    .await
    {
        Ok(rows) => Json(json!(rows)).into_response(),
        Err(e) => crate::routes::err(axum::http::StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
            .into_response(),
    }
}
