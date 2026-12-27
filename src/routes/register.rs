use crate::models::now_iso;
use crate::routes::ok;
use crate::state::AppState;
use axum::extract::State;
use axum::response::IntoResponse;
use axum::Json;
use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct RegisterReq {
    pub mac: String,
    pub ip: Option<String>,
    pub disk: Option<String>,
    pub capacity_bytes: Option<i64>,
    pub uefi: Option<i64>,
    pub current_image_version: Option<String>,
}

pub async fn register(
    State(state): State<AppState>,
    Json(req): Json<RegisterReq>,
) -> impl IntoResponse {
    if req.mac.trim().is_empty() {
        return crate::routes::err(axum::http::StatusCode::BAD_REQUEST, "mac is required")
            .into_response();
    }
    let ts = now_iso();
    let res = sqlx::query(
        r#"INSERT INTO machines(mac, ip, disk, capacity_bytes, uefi, status, current_image_version, last_seen)
           VALUES (?, ?, ?, ?, ?, 'idle', ?, ?)
           ON CONFLICT(mac) DO UPDATE SET
             ip=excluded.ip, disk=excluded.disk, capacity_bytes=excluded.capacity_bytes,
             uefi=excluded.uefi, last_seen=excluded.last_seen,
             current_image_version=COALESCE(excluded.current_image_version, machines.current_image_version)"#,
    )
    .bind(&req.mac)
    .bind(&req.ip)
    .bind(&req.disk)
    .bind(req.capacity_bytes)
    .bind(req.uefi.unwrap_or(1))
    .bind(&req.current_image_version)
    .bind(&ts)
    .execute(&state.pool)
    .await;

    match res {
        Ok(_) => ok().into_response(),
        Err(e) => {
            tracing::error!("register failed: {}", e);
            crate::routes::err(axum::http::StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
                .into_response()
        }
    }
}
